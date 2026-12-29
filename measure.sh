#!/bin/zsh
# What the quick check costs: 100 checks of the release build with a new history, then 20 with the
# largest one. Writes under 3 MB, to a new folder below the one given, and removes its own files again.
# Use: ./measure.sh <folder>
set -eu
cd "$(dirname "$0")"
under=${1:?a folder for the test files is missing}
cargo build --quiet --release --package disk-watcher
program=$PWD/target/release/disk-watcher

DISK_WATCHER_HOME=$(mktemp -d "$under/disk-watcher-measure.XXXXXX")
export DISK_WATCHER_HOME DISK_WATCHER_TELL=file
state="$DISK_WATCHER_HOME/Library/Application Support/disk-watcher"
trap '"$program" uninstall >/dev/null; find "$DISK_WATCHER_HOME" -type d -empty -delete' EXIT

# Microseconds of the user's and the system's part, and the most memory in kilobytes.
TIMEFMT='%uU %uS %M'
measure() {
    local results
    results=$( { for i in {1..$1}; do time "$program" tick; done } 2>&1 | tr -d us)
    print -r -- "$results" | awk '{ print $1 + $2, $3 }' | sort -n | awk -v what="$2" '
        { cpu[NR] = $1; if ($2 > memory) memory = $2 }
        END { printf "%s: %d checks, CPU median %.2f ms, most %.2f ms, memory at most %.1f MB\n",
              what, NR, cpu[int((NR + 1) / 2)] / 1000, cpu[NR] / 1000, memory / 1024 }'
    # A check writes one of the two files, up to its line "checksum".
    awk '{ n += length($0) + 1 } /^checksum/ { print "  written per check: " n " bytes"; exit }' \
        "$state/history-a.txt"
}

"$program" tick
measure 100 "new history"
cargo test --quiet --package disk-watcher -- --ignored write_a_full_history >/dev/null
measure 20 "35 days of history"
ls -l "$program" | awk '{ printf "program: %.0f KB\n", $5 / 1024 }'
