//! J1.7: one line per start by launchd, with the clocks, so the gaps between starts can be measured.
//! Use: `tick <log file> [seconds to stay running]`. Writes nothing after 200 lines.

use std::fs::OpenOptions;
use std::io::Write;

unsafe extern "C" {
    fn mach_continuous_time() -> u64;
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
}

fn clock(id: libc::clockid_t) -> f64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

/// Raw bytes of one kernel value.
fn sysctl(name: &std::ffi::CStr) -> Vec<u8> {
    let mut buf = vec![0u8; 64];
    let mut len = buf.len();
    let ok = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    buf.truncate(if ok == 0 { len } else { 0 });
    buf
}

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("log file");
    let stay: u64 = args.next().map_or(0, |s| s.parse().expect("seconds"));
    if std::fs::read_to_string(&path).map_or(0, |s| s.lines().count()) >= 200 {
        return Ok(());
    }
    let mut tb = [0u32; 2];
    unsafe { mach_timebase_info(&mut tb) };
    let seconds = |ticks: u64| ticks as f64 * f64::from(tb[0]) / f64::from(tb[1]) / 1e9;
    let boot = sysctl(c"kern.boottime");
    let boot = boot
        .first_chunk::<8>()
        .map_or(0, |b| i64::from_ne_bytes(*b));
    let session = sysctl(c"kern.bootsessionuuid");
    let mut load = [0f64; 3];
    unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let line = |end: &str| {
        format!(
            "{end} wall={:.3} raw={:.3} uptime={:.3} cont={:.3} abs={:.3} boot={boot} session={} load={:.2}",
            clock(libc::CLOCK_REALTIME),
            clock(libc::CLOCK_MONOTONIC_RAW),
            clock(libc::CLOCK_UPTIME_RAW),
            seconds(unsafe { mach_continuous_time() }),
            seconds(unsafe { mach_absolute_time() }),
            String::from_utf8_lossy(&session).trim_end_matches('\0'),
            load[0],
        )
    };
    let mut log = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(log, "{}", line("start"))?;
    if stay > 0 {
        std::thread::sleep(std::time::Duration::from_secs(stay.min(60)));
        writeln!(log, "{}", line("end"))?;
    } else {
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let cpu = |t: libc::timeval| t.tv_sec as f64 * 1e3 + f64::from(t.tv_usec) / 1e3;
        writeln!(
            log,
            "cost cpu_ms={:.2} maxrss_kb={}",
            cpu(usage.ru_utime) + cpu(usage.ru_stime),
            usage.ru_maxrss / 1024
        )?;
    }
    Ok(())
}
