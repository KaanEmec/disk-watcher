//! What starts the checks on a Mac: a job of launchd.

use std::process::{Command, Stdio};

use crate::places::Places;

pub const NAME: &str = "local.disk-watcher";
/// The files of the program, the one for people first.
pub const PROGRAMS: [&str; 1] = ["disk-watcher"];
pub const TOOL: &str = "launchctl";

/// `Background` lets everything else go first.
pub fn job(program: &str) -> String {
    let program = program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{NAME}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		<string>tick</string>
	</array>
	<key>StartInterval</key>
	<integer>60</integer>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Background</string>
</dict>
</plist>
"#
    )
}

pub fn job_file(program: &str) -> Vec<u8> {
    job(program).into_bytes()
}

fn domain() -> String {
    // SAFETY: takes nothing and cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

pub fn stop_command() -> Vec<String> {
    vec!["bootout".into(), format!("{}/{NAME}", domain())]
}

pub fn start_command(p: &Places) -> Vec<String> {
    let job = p.job.display().to_string();
    vec!["bootstrap".into(), domain(), job]
}

/// In a test launchd is left alone.
pub fn run(p: &Places, args: &[String]) -> bool {
    if p.testing {
        println!("Not run in a test: launchctl {}", args.join(" "));
        return true;
    }
    Command::new("/bin/launchctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether launchd knows the job.
pub fn running(p: &Places) -> bool {
    if p.testing {
        return p.job.exists();
    }
    run(p, &["print".into(), format!("{}/{NAME}", domain())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_survives_a_strange_home_folder() {
        let text = job("/Users/a & <b>/disk-watcher");
        assert!(text.contains("<string>/Users/a &amp; &lt;b&gt;/disk-watcher</string>"));
    }
}
