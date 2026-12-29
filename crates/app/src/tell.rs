//! Shows a message on the screen. The only place that knows how.
//!
//! The message is a small window of the system that stays until someone answers it. A process of its own
//! holds it, so that a check can end: `disk-watcher message`, about 6 MB and no processor time.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::places::Places;
use crate::system::dialog::{self, Answer};
use crate::system::processes;
use crate::{SYSTEM, commands, store};

pub struct Message {
    pub title: String,
    pub text: String,
    /// The same for all messages about one incident. For the log and the tests.
    pub incident: String,
    pub urgent: bool,
    /// The latest report belongs to it, so the window gets buttons for it.
    pub report: bool,
}

const SHOWN: &str = "shown";
const LONGEST: Duration = Duration::from_secs(5);

/// Returns when the message is on the screen, or why it could not be shown.
pub fn send(p: &Places, m: &Message) -> Result<(), String> {
    if let Some(to) = &p.tell {
        let level = level(m.urgent);
        let line = format!("{level}\t{}\t{}\t{}\n", m.incident, m.title, m.text);
        if to == "print" {
            print!("{line}");
            return Ok(());
        }
        return store::append(&p.logs.join("told.txt"), &line).map_err(|e| e.to_string());
    }
    let failed = |e: io::Error| format!("the window for the message did not start: {e}");
    let mut command = Command::new(std::env::current_exe().map_err(failed)?);
    command.args(["message", level(m.urgent), &m.title, &m.text]);
    command.args(m.report.then_some("--report"));
    command.stdin(Stdio::null()).stderr(Stdio::null());
    command.stdout(Stdio::piped());
    let mut child = start_apart(&mut command).map_err(failed)?;
    let Some(answer) = child.stdout.take() else {
        return Err("the window for the message gave no answer".into());
    };
    // A check must never hang on it.
    let (done, wait) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(answer).read_line(&mut line);
        done.send(line)
    });
    match wait.recv_timeout(LONGEST) {
        Ok(line) if line.trim_end() == SHOWN => Ok(()),
        _ => {
            // There may be a window already. On a Mac it would stay without its process, and the next
            // check would open another one, so the process first gets time to close it.
            #[cfg(target_os = "macos")]
            {
                // SAFETY: only a signal to our own child, which has not been waited for yet.
                unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
                thread::sleep(Duration::from_secs(1));
            }
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("{SYSTEM} did not show the message"))
        }
    }
}

fn level(urgent: bool) -> &'static str {
    if urgent { "urgent" } else { "warning" }
}

/// Starts a process that stays when this one ends.
/// Without a session of its own, launchd would end the process together with the check.
#[cfg(target_os = "macos")]
pub fn start_apart(command: &mut Command) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` may be called between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    }
    .spawn()
}

#[cfg(windows)]
pub fn start_apart(command: &mut Command) -> io::Result<Child> {
    processes::start_apart(command)
}

/// The process that holds the window. It takes the place of an older message of its level, and an
/// Urgent one also that of a Warning: never more than two windows.
pub fn window(p: &Places, level: &str, title: &str, text: &str, report: bool) -> bool {
    let urgent = level == "urgent";
    let buttons = ["OK", "Show Report", "Copy Prompt"];
    let buttons = if report { &buttons[..] } else { &buttons[..1] };
    let Some(window) = dialog::show(title, text, urgent, buttons) else {
        return false;
    };
    close(p, urgent);
    // Without room on the disk the next message only cannot close this one.
    let _ = store::overwrite(&p.window(urgent), &format!("{}\n", std::process::id()));
    println!("{SHOWN}");
    let _ = io::stdout().flush();
    match window.answer() {
        Answer::First => true,
        Answer::Second => {
            let mut open = match cfg!(windows) {
                true => Command::new("notepad.exe"),
                false => Command::new("/usr/bin/open"),
            };
            open.args((!cfg!(windows)).then_some("-t")).arg(p.latest());
            open.status().is_ok_and(|s| s.success())
        }
        Answer::Third => commands::copy_prompt(p),
    }
}

/// Closes the open windows: those of Warnings, and the Urgent ones too.
pub fn close(p: &Places, urgent: bool) {
    let open = [p.window(false), p.window(true)];
    for path in &open[..=usize::from(urgent)] {
        let pid = store::read_small(path).trim().parse().ok();
        // The number may belong to another program by now, or even to this process.
        if let Some(pid) = pid.filter(|pid| processes::is_another_of_this_program(*pid)) {
            #[cfg(target_os = "macos")]
            // SAFETY: only a signal to an earlier process of this program.
            unsafe {
                libc::kill(pid, libc::SIGTERM)
            };
            #[cfg(windows)]
            dialog::close(pid);
        }
    }
}
