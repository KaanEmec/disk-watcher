//! Installs, updates and removes the program. No admin rights, and nothing outside the list in
//! `Places::created`.

use std::fs::{self, File};
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use watcher_detect::Caps;

use crate::commands::Done;
use crate::places::{Kind, Places};
use crate::{SYSTEM, starter, store, tell};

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
        println!("  {} {}", starter::TOOL, starter::stop_command().join(" "));
        println!(
            "  {} {}",
            starter::TOOL,
            starter::start_command(p).join(" ")
        );
        println!(
            "\nThe file that starts it:\n{}",
            starter::job(&p.checker().display().to_string())
        );
        return Ok(true);
    }
    if cfg!(windows) {
        // Windows does not replace a program that runs.
        starter::run(p, &starter::stop_command());
        let _lock = File::open(p.check_lock()).inspect(|f| drop(f.lock()));
        tell::close(p, true);
    }
    put_files(p)?;
    // An older version may not be running: that is no failure.
    starter::run(p, &starter::stop_command());
    // The system may need a moment to end the older version.
    let started = (0..10).any(|_| {
        starter::run(p, &starter::start_command(p)) || {
            sleep(Duration::from_millis(500));
            false
        }
    });
    if !started {
        return Err(format!(
            "{SYSTEM} did not accept the job. Try: disk-watcher install"
        ));
    }
    println!("Installed. It checks the disk every minute. To see how it is: disk-watcher status");
    let program = p.program();
    if cfg!(windows) {
        println!("To type only disk-watcher in PowerShell, add this line to your $PROFILE:");
        println!("  Set-Alias disk-watcher '{}'", program.display());
    } else {
        println!("To type only disk-watcher in a terminal, add this line to ~/.zshrc:");
        println!("  alias disk-watcher='{}'", program.display());
    }
    Ok(true)
}

fn put_files(p: &Places) -> Result<(), String> {
    let failed = |what: &str, e: std::io::Error| format!("{what} could not be written: {e}");
    let checker = p.checker();
    let name = checker
        .to_str()
        .ok_or("the path of the home folder is not valid text")?;
    store::prepare(p).map_err(|e| failed("its files", e))?;
    let me = std::env::current_exe().map_err(|e| failed("the program", e))?;
    if !store::is_this_program(&p.program()) {
        for program in starter::PROGRAMS {
            // The others are beside this one.
            let from = match program == starter::PROGRAMS[0] {
                true => me.clone(),
                false => me.with_file_name(program),
            };
            put_program(&from, &p.state.join(program)).map_err(|e| failed("the program", e))?;
        }
    }
    if !p.settings().exists() {
        let text = Caps::default().render();
        fs::write(p.settings(), text).map_err(|e| failed("the settings", e))?;
    }
    let folder = p.job.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(folder)
        .and_then(|()| fs::write(&p.job, starter::job_file(name)))
        .map_err(|e| failed("the job for the system", e))
}

/// Never overwritten in place: a check may be running from it.
fn put_program(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut new = to.as_os_str().to_owned();
    new.push(".new");
    fs::copy(from, &new)?;
    // On Windows the window of a message needs a moment to end.
    let tries = if cfg!(windows) { 20 } else { 0 };
    for _ in 0..tries {
        if fs::rename(&new, to).is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(100));
    }
    fs::rename(&new, to)
}

pub fn uninstall(p: &Places, keep_reports: bool, dry: bool) -> Done {
    let mut all = p.created();
    if keep_reports {
        all.retain(|(path, ..)| *path != p.logs && *path != p.latest() && *path != p.reports());
    }
    if dry {
        let stop = starter::stop_command().join(" ");
        println!("It would run: {} {stop}", starter::TOOL);
        println!("and remove these, if they are there:");
        for (path, ..) in &all {
            println!("  {}", path.display());
        }
        return Ok(true);
    }
    starter::run(p, &starter::stop_command());
    // A closer look may still write its report and show its message. It ends within 30 seconds.
    let locks = [p.check_lock(), p.look_lock()].map(|lock| {
        let file = File::open(lock).ok();
        file.inspect(|f| drop(f.lock()))
    });
    tell::close(p, true);
    if p.tell.is_some() {
        let _ = fs::remove_file(p.logs.join("told.txt"));
    }
    #[cfg_attr(target_os = "macos", expect(unused_mut))]
    let mut left = store::remove(all, p);
    drop(locks);
    #[cfg(windows)]
    remove_after_the_end(p, &mut left);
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

/// Windows does not remove a program that runs. When it is this one, a hidden command prompt does it
/// two seconds later: this one file, then the folder, and that only if it is empty.
#[cfg(windows)]
fn remove_after_the_end(p: &Places, left: &mut Vec<std::path::PathBuf>) {
    use std::os::windows::process::CommandExt;

    let (program, folder) = (p.program(), &p.state);
    let mine = |path: &std::path::PathBuf| *path == program || path == folder;
    if !store::is_this_program(&program) || !left.iter().all(mine) {
        return;
    }
    let wait = "ping -n 3 127.0.0.1 >nul";
    let (file, name) = (starter::PROGRAMS[0], "disk-watcher");
    let mut prompt = std::process::Command::new("cmd.exe");
    // The folder is given as the place to start in, so its name is never part of a command.
    prompt.current_dir(folder).raw_arg(format!(
        "/d /c \"{wait} & del /q {file} & cd .. & rmdir {name}\""
    ));
    prompt
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if tell::start_apart(&mut prompt).is_ok() {
        left.clear();
    }
}
