# disk-watcher

A small program for Mac and Windows that warns you early when something fills your disk: far too much space, or far
too many files. It names the folder and the likely program, and otherwise stays quiet.

**Windows** is newer and less tested: it has run on one PC, and not yet with a disk that really fills up.

It is not only for a full disk. It notices that much more is being used up than is normal, while there is
still time to do something. Ordinary downloads, builds and updates stay below its limits.

**It only watches.** It never deletes, moves or stops anything. It reads names, sizes and dates, never the
contents of a file. It needs no admin password and never uses the network.

**It costs almost nothing.** A check once a minute takes about 3 milliseconds and 7 MB of memory, then the
program ends. Between two checks nothing runs.

## Install

There is no finished package yet. With [Rust](https://rustup.rs) installed:

```
cargo build --release -p disk-watcher
target/release/disk-watcher install --dry-run    # lists every file it would create
target/release/disk-watcher install
```

Install a newer version in the same way; your history and settings stay. disk-watcher does not look for
new versions itself, because it never uses the network.

## What the messages mean

A message is a small window that stays until you answer it, with buttons to show the report and to copy a
text for a coding agent.

| | When | What to do |
|---|---|---|
| **Warning** | far more space or files were used up than is reasonable, and it was not cleaned up again | look at the report when you have time |
| **URGENT** | the disk is nearly full, or will be within minutes | stop the program that is named, or make room, now |

If your normal work passes a limit, change it. The Warning says how.

## Commands

| | |
|---|---|
| `disk-watcher status` | what it sees now, its limits, and its own problems |
| `disk-watcher report` | the latest report; with `--copy` its text for a coding agent goes to the clipboard |
| `disk-watcher check --look` | check now, and show what grew in the last 24 hours |
| `disk-watcher caps` | every limit; `caps space-day 150GB` changes one, `caps default` restores all |
| `disk-watcher pause 2h` | no Warnings for a while; URGENT ones still come |
| `disk-watcher test-message` | show a message, to see that they arrive |
| `disk-watcher uninstall` | remove everything it created; `--keep-reports` keeps the reports |

The latest report is always `~/Library/Logs/disk-watcher/latest.txt`, on Windows
`%LOCALAPPDATA%\disk-watcher\reports\latest.txt`.

## What it cannot do

- It cannot warn you while it does not run. `status` shows when it last looked, and a check notices if
  earlier ones were missed.
- A program that writes 1 GB per second fills 100 GB in less than two minutes. The message may then come too late.
- It cannot reach you when you are not at the computer, and it does not stop the program.
- On a Mac it does not look into places that macOS protects, such as Documents, Downloads or Photos, and it
  cannot see how much the programs of the system or of other users write. The report says what is missing.
- On Windows it finds folders only on NTFS drives, and does not know the number of files on the disk, only how
  many came and went. After about 280,000 new files the older changes are lost, and the report says so.
- It watches the disk of the computer itself, not external or backup disks.
- It names the *likely* program. That is a lead, not a proof.

## Remove

`disk-watcher uninstall` removes everything it created.

## For developers

- `crates/detect` decides when something is wrong, `crates/report` puts it into words. Neither calls the system.
- `crates/macos` asks macOS, `crates/windows` asks Windows, `crates/app` joins the parts.
- `./check.sh` runs all checks. Tests that write to a disk run only under `tools/disk-guard`; read its README first.
- `./measure.sh`, on Windows `measure.ps1`, measures the processor time and memory of a check.
- On Windows the build makes two programs, which belong side by side: `disk-watcher.exe` for you, and
  `disk-watcher-check.exe`, the same one without a console window, for Task Scheduler.

## Licence

Copyright (C) 2026 Kaan Emeç

disk-watcher is free software under the [GNU General Public License, version 3](LICENSE). You may use, change and
share it. If you pass on a version of it, changed or not, it must stay under the same licence, with its source code.

It comes **without any warranty**, as far as the law allows: you use it at your own risk.
