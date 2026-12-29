//! Installs, updates and removes the program. No admin rights, and nothing outside the list in
//! `Places::created`.

use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use watcher_detect::Caps;

use crate::commands::Done;
use crate::places::{Kind, LABEL, Places};
use crate::{store, tell};

/// `Background` lets everything else go first.
fn job(program: &str) -> String {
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
	<string>{LABEL}</string>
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

fn domain() -> String {
    // SAFETY: takes nothing and cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn stop_command() -> Vec<String> {
    vec!["bootout".into(), format!("{}/{LABEL}", domain())]
}

fn start_command(p: &Places) -> Vec<String> {
    let job = p.job.display().to_string();
    vec!["bootstrap".into(), domain(), job]
}

/// In a test launchd is left alone.
fn launchctl(p: &Places, args: &[String]) -> bool {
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
    launchctl(p, &["print".into(), format!("{}/{LABEL}", domain())])
}

fn list(p: &Places) {
    for (path, kind, about) in p.created() {
        let slash = if matches!(kind, Kind::File) { "" } else { "/" };
        println!("  {}{slash}  ({about})", path.display());
    }
}

pub fn install(p: &Places, dry: bool) -> Done {
    if dry {
        println!("It would create these files and folders, under 20 MB in all:");
        list(p);
        println!("and run these commands, the first one only stops an older version:");
        println!("  launchctl {}", stop_command().join(" "));
        println!("  launchctl {}", start_command(p).join(" "));
        println!(
            "\nThe file that starts it:\n{}",
            job(&p.program().display().to_string())
        );
        return Ok(true);
    }
    put_files(p)?;
    // An older version may not be running: that is no failure.
    launchctl(p, &stop_command());
    // launchd may need a moment to end the older version.
    let started = (0..10).any(|_| {
        launchctl(p, &start_command(p)) || {
            sleep(Duration::from_millis(500));
            false
        }
    });
    if !started {
        return Err("macOS did not accept the job. Try: disk-watcher install".into());
    }
    println!("Installed. It checks the disk every minute. To see how it is: disk-watcher status");
    println!("To type only disk-watcher in a terminal, add this line to ~/.zshrc:");
    println!("  alias disk-watcher='{}'", p.program().display());
    Ok(true)
}

fn put_files(p: &Places) -> Result<(), String> {
    let failed = |what: &str, e: std::io::Error| format!("{what} could not be written: {e}");
    let program = p.program();
    let name = program
        .to_str()
        .ok_or("the path of the home folder is not valid text")?;
    store::prepare(p).map_err(|e| failed("its files", e))?;
    let me = std::env::current_exe().map_err(|e| failed("the program", e))?;
    if fs::canonicalize(&me).ok() != fs::canonicalize(&program).ok() {
        // Never overwritten in place: a check may be running from it.
        let new = p.state.join("disk-watcher.new");
        fs::copy(&me, &new)
            .and_then(|_| fs::rename(&new, &program))
            .map_err(|e| failed("the program", e))?;
    }
    if !p.settings().exists() {
        let text = Caps::default().render();
        fs::write(p.settings(), text).map_err(|e| failed("the settings", e))?;
    }
    let folder = p.job.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(folder)
        .and_then(|()| fs::write(&p.job, job(name)))
        .map_err(|e| failed("the job for macOS", e))
}

pub fn uninstall(p: &Places, keep_reports: bool, dry: bool) -> Done {
    let mut all = p.created();
    if keep_reports {
        all.retain(|(path, ..)| *path != p.logs && *path != p.latest() && *path != p.reports());
    }
    if dry {
        println!("It would run: launchctl {}", stop_command().join(" "));
        println!("and remove these, if they are there:");
        for (path, ..) in &all {
            println!("  {}", path.display());
        }
        return Ok(true);
    }
    launchctl(p, &stop_command());
    // A closer look may still write its report and show its message. It ends within 30 seconds.
    let locks = [p.check_lock(), p.look_lock()].map(|lock| {
        let file = File::open(lock).ok();
        file.inspect(|f| drop(f.lock()))
    });
    tell::close(p, true);
    if p.tell.is_some() {
        let _ = fs::remove_file(p.logs.join("told.txt"));
    }
    let left = store::remove(all, p);
    drop(locks);
    if left.is_empty() {
        println!("Removed.");
        if keep_reports {
            println!("Your reports are still in {}", p.logs.display());
        }
        return Ok(true);
    }
    println!("These could not be removed. Something else may be in them:");
    for path in &left {
        println!("  {}", path.display());
    }
    Ok(false)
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
