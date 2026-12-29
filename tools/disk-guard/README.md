# disk-guard

Runs one disk test at a time, inside fixed limits, and leaves nothing behind. It is a tool for the
people and agents who work on this repository. It is not part of the product.

```
cargo build -p disk-guard
target/debug/disk-guard run --job J1.2 --files 100 --seconds 30 -- /full/path/to/test arguments
target/debug/disk-guard check
```

- The test runs in a new volume of 256 MB, whose path is in `DISK_GUARD`. On macOS the system refuses
  every write anywhere else.
- `--real PATH` (repeated) is for the few jobs that must use the real disk: no volume, and the test can
  make exactly these new files. Each needs a part of its path that starts with `disk-watcher-test`.
- Every 2 seconds it prints what the test and the real disk do. Read it while it runs.
- It ends with 0 (test fine), 1 (test failed), 2 (refused), 3 (stopped by the guard) or 4 (something is
  left behind).
- The limits are numbers in `src/limits.rs`. Options can only lower them.

## What it does not see

- Files are counted while they exist. A test that makes and deletes the same files again and again is
  limited only by its bytes and its time, so give every loop a fixed end.
- A helper that lives for less than about 50 ms may not be counted, on macOS.
- Work that a test asks another program to do (launchd, `hdiutil`, `open`) runs outside the guard.
- On Windows nothing refuses a write elsewhere. There is no test volume there before J8.1.

## Its own tests

Plain `cargo test` uses only memory. The disk tests are described at the top of `tests/disk.rs`; all
together they count as about 2 GB.
