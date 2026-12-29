//! What starts the checks on Windows: a task of the user in Task Scheduler. No admin rights.

use std::process::{Command, Output, Stdio};

use crate::places::Places;
use crate::system::processes;

pub use crate::system::processes::PROGRAMS;

pub const NAME: &str = "disk-watcher";
pub const TOOL: &str = "schtasks";

/// Priority 7 is below normal, for the processor and the disk: everything else goes first.
/// The task runs only while the user is signed in, because only then is there a screen for a message.
/// It never wakes the computer, and runs on battery, which a task does not do by itself.
pub fn job(program: &str) -> String {
    let program = program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Checks every minute whether something fills the disk. It only watches.</Description>
  </RegistrationInfo>
  <Triggers>
    <TimeTrigger>
      <StartBoundary>2026-01-01T00:00:00</StartBoundary>
      <Repetition>
        <Interval>PT1M</Interval>
      </Repetition>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
      <Arguments>tick</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// `schtasks` wants 16 bits a letter, with the mark that says so.
pub fn job_file(program: &str) -> Vec<u8> {
    let text = job(program).replace('\n', "\r\n");
    let units = [0xfeff].into_iter().chain(text.encode_utf16());
    units.flat_map(u16::to_le_bytes).collect()
}

pub fn stop_command() -> Vec<String> {
    ["/Delete", "/TN", NAME, "/F"].map(String::from).into()
}

pub fn start_command(p: &Places) -> Vec<String> {
    let job = p.job.display().to_string();
    let args = ["/Create", "/TN", NAME, "/XML", &job, "/F"];
    args.map(String::from).into()
}

/// In a test Task Scheduler is left alone.
pub fn run(p: &Places, args: &[String]) -> bool {
    if p.testing {
        println!("Not run in a test: schtasks {}", args.join(" "));
        return true;
    }
    answer(args).is_some_and(|out| out.status.success())
}

fn answer(args: &[String]) -> Option<Output> {
    let folder = std::env::var_os("SystemRoot")?;
    let program = std::path::Path::new(&folder).join(r"System32\schtasks.exe");
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    processes::without_window(&mut command).output().ok()
}

/// Whether Task Scheduler knows the task and it is not switched off.
pub fn running(p: &Places) -> bool {
    if p.testing {
        return p.job.exists();
    }
    let args = ["/Query", "/TN", NAME, "/XML"].map(String::from);
    answer(&args).is_some_and(|out| {
        // It answers with 8 or 16 bits a letter. The words that count have only plain letters.
        let text: Vec<u8> = out.stdout.into_iter().filter(|b| *b != 0).collect();
        out.status.success() && !is_off(&String::from_utf8_lossy(&text))
    })
}

fn is_off(task: &str) -> bool {
    let settings = task.split("<Settings>").nth(1).unwrap_or("");
    settings.contains("<Enabled>false</Enabled>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_survives_a_strange_home_folder() {
        let text = job(r"C:\Users\a & b\disk-watcher-check.exe");
        assert!(text.contains(r"<Command>C:\Users\a &amp; b\disk-watcher-check.exe</Command>"));
        assert_eq!(job_file("x")[..4], [0xff, 0xfe, b'<', 0]);
    }

    #[test]
    fn a_task_that_was_switched_off_is_noticed() {
        assert!(!is_off(&job("x")));
        let off = job("x").replace("<Settings>", "<Settings><Enabled>false</Enabled>");
        assert!(is_off(&off));
    }
}
