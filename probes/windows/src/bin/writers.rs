//! J1.10: what each process writes, without admin rights.
//!   writers rights             what can be read about which processes
//!   writers now SECONDS N      the N that wrote most in that time, with their parents
//!   writers cost               two samples at once, and what they cost
//! Only under disk-guard:
//!   writers try MB FILE MAPPED one process each writes so much to a file, to a pipe and to the
//!                              network, and half of it to a file through memory

#[cfg(windows)]
fn main() {
    if let Err(e) = probe::go() {
        eprintln!("writers: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod probe {
    use std::collections::HashMap;
    use std::error::Error;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::ptr::null;
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant};

    use probes_windows::own::used;
    use probes_windows::processes::{FULL, Process, USUAL, all, ask, parent, using};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
    };

    type Done = Result<(), Box<dyn Error>>;
    const MIB: usize = 1 << 20;

    pub fn go() -> Done {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let guarded = std::env::var_os("DISK_GUARD").is_some();
        match args[..] {
            ["rights"] => rights(),
            ["now", seconds, n] => now(seconds.parse()?, n.parse()?),
            ["cost"] => {
                let start = Instant::now();
                let (a, b) = (sample()?, sample()?);
                println!(
                    "{} and {} processes, {} us, {}",
                    a.len(),
                    b.len(),
                    start.elapsed().as_micros(),
                    used()
                );
                Ok(())
            }
            ["try", mib, file, mapped] if guarded => try_all(mib.parse()?, file, mapped),
            ["child", mib, ref what @ ..] if guarded => child(mib.parse()?, what),
            _ => Err("see the top of writers.rs; `try` runs only under disk-guard".into()),
        }
    }

    fn sample() -> Result<Vec<Process>, String> {
        all(USUAL).map_err(|s| format!("status {s:x}"))
    }

    fn rights() -> Done {
        let list = sample()?;
        let (mut open, mut denied, mut differ) = (0, Vec::new(), 0);
        for p in list.iter().filter(|p| p.id != 0) {
            match ask(p.id) {
                Ok((_, started, _)) => {
                    open += 1;
                    differ += u32::from(started != p.started);
                }
                Err(_) => denied.push(p),
            }
        }
        println!(
            "{} processes in the list, all with name, parent, start and bytes",
            list.len()
        );
        println!("{open} can be opened (program file), {differ} of them with another start time");
        println!(
            "{} cannot; of these {} have written something",
            denied.len(),
            denied.iter().filter(|p| p.written > 0).count()
        );
        let gone = |p: &&Process| p.parent != 0 && !list.iter().any(|q| q.id == p.parent);
        let again = |p: &&Process| {
            list.iter()
                .any(|q| q.id == p.parent && q.id != 0 && q.id != p.id && q.started > p.started)
        };
        println!(
            "parent has ended: {}; its number belongs to a younger process now: {}",
            list.iter().filter(gone).count(),
            list.iter().filter(again).count()
        );
        match all(FULL) {
            Ok(_) => println!("list with the bytes sent to a disk: works"),
            Err(s) => println!("list with the bytes sent to a disk: refused, status {s:x}"),
        }
        Ok(())
    }

    fn chain(list: &[Process], p: &Process) -> String {
        let (mut names, mut at) = (vec![p.name.clone()], p);
        while let Some(up) = parent(list, at).filter(|_| names.len() < 12) {
            names.push(up.name.clone());
            at = up;
        }
        names.join(" < ")
    }

    /// Most bytes first.
    fn grown(a: &[Process], b: &[Process]) -> Vec<(u64, Process)> {
        let before: HashMap<_, _> = a.iter().map(|p| ((p.id, p.started), p.written)).collect();
        let mut out: Vec<_> = b
            .iter()
            .map(|p| {
                let was = before.get(&(p.id, p.started)).copied().unwrap_or(0);
                (p.written.saturating_sub(was), p.clone())
            })
            .collect();
        out.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        out
    }

    fn now(seconds: u64, n: usize) -> Done {
        let a = sample()?;
        sleep(Duration::from_secs(seconds.min(60)));
        let b = sample()?;
        for (bytes, p) in grown(&a, &b).iter().take(n) {
            println!("{bytes:>12} {}", chain(&b, p));
        }
        let me = b.iter().find(|p| p.id == std::process::id());
        println!("this one: {}", me.map_or(String::new(), |p| chain(&b, p)));
        Ok(())
    }

    fn try_all(mib: usize, file: &str, mapped: &str) -> Done {
        if mib > 20 {
            return Err("at most 20 MB".into());
        }
        let size = mib.to_string();
        let me = std::env::current_exe()?;
        let start = |args: &[&str]| {
            let mut command = Command::new(&me);
            command
                .args(["child", &size])
                .args(args)
                .stdin(Stdio::null());
            command
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port().to_string();
        let net = thread::spawn(move || -> io::Result<u64> {
            io::copy(&mut listener.accept()?.0, &mut io::sink())
        });
        let mut children = vec![
            ("file", start(&["file", file]).spawn()?),
            ("memory", start(&["memory", mapped]).spawn()?),
            ("network", start(&["network", &port]).spawn()?),
        ];
        let mut sender = start(&["pipe"]).stdout(Stdio::piped()).spawn()?;
        let pipe = sender.stdout.take().ok_or("no pipe")?;
        children.push(("pipe", sender));
        children.push(("pipe, reader", start(&["read"]).stdin(pipe).spawn()?));
        // They begin after one second, need about three, and stay until the seventh.
        sleep(Duration::from_millis(500));
        let a = sample()?;
        sleep(Duration::from_secs(5));
        let b = sample()?;
        for path in [file, mapped] {
            let users = using(Path::new(path));
            println!(
                "open now: {:?}, asked for {path}",
                users.map_err(|e| e.to_string())
            );
        }
        let folder = Path::new(file).parent().ok_or("no folder")?;
        println!("users of its folder: {:?}", using(folder).map(|u| u.len()));
        let grown = grown(&a, &b);
        for (what, child) in &children {
            let id = child.id();
            let place = grown.iter().position(|(_, p)| p.id == id).ok_or("gone")?;
            let (bytes, p) = &grown[place];
            println!(
                "{what}: process {id}, counter {bytes} in {} writes, other {}, place {}",
                p.writes,
                p.other,
                place + 1
            );
        }
        let writer = children[0].1.id();
        if let Some((_, p)) = grown.iter().find(|(_, p)| p.id == writer) {
            println!("parents: {}", chain(&b, p));
        }
        for (what, mut child) in children {
            println!("{what}: {}", child.wait()?);
        }
        println!(
            "received from the network: {:?}",
            net.join().map_err(|_| "network")??
        );
        Ok(())
    }

    fn child(mib: usize, what: &[&str]) -> Done {
        let end = Instant::now() + Duration::from_secs(7);
        let stay = || sleep(end.saturating_duration_since(Instant::now()));
        sleep(Duration::from_secs(1));
        let block = vec![7u8; MIB];
        // Kept open until the end, so that the second sample sees everything.
        let send = |to: &mut dyn Write| -> io::Result<()> {
            for _ in 0..mib.min(20) {
                to.write_all(&block)?;
                sleep(Duration::from_millis(100));
            }
            to.flush()?;
            stay();
            Ok(())
        };
        match what {
            ["file", path] => send(&mut File::create(path)?)?,
            ["pipe"] => send(&mut io::stdout().lock())?,
            ["network", port] => {
                send(&mut TcpStream::connect((
                    "127.0.0.1",
                    port.parse::<u16>()?,
                ))?)?;
            }
            ["read"] => {
                let mut bytes = Vec::new();
                io::stdin()
                    .lock()
                    .take(64 * MIB as u64)
                    .read_to_end(&mut bytes)?;
            }
            ["memory", path] => {
                let file = File::options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(path)?;
                let size = mib.min(20) * MIB / 2;
                // SAFETY: the file is open; the view has `size` bytes and lives until the end.
                unsafe {
                    let map = CreateFileMappingW(
                        file.as_raw_handle(),
                        null(),
                        PAGE_READWRITE,
                        0,
                        size as u32,
                        null(),
                    );
                    if map.is_null() {
                        return Err(io::Error::last_os_error().into());
                    }
                    let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, size);
                    if view.Value.is_null() {
                        return Err(io::Error::last_os_error().into());
                    }
                    view.Value.cast::<u8>().write_bytes(7, size);
                }
                stay();
            }
            _ => return Err("no such child".into()),
        }
        Ok(())
    }
}
