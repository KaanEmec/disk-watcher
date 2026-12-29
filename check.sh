#!/bin/sh
# All checks that write nothing but build output. Disk tests are separate: tools/disk-guard/README.md
set -eu
cd "$(dirname "$0")"

cargo fmt --all --check
cargo clippy --quiet --workspace --all-targets -- -D warnings
cargo test --quiet --workspace

# The shared parts never call the system, and the only outside code is the system's own interface.
for part in watcher-detect watcher-report; do
    if [ "$(cargo tree --quiet --package $part --edges normal --prefix none | wc -l)" -ne 1 ]; then
        echo "$part must not depend on anything" >&2
        exit 1
    fi
done
outside=$(cargo tree --quiet --package disk-watcher --edges normal --prefix none --target all |
    awk '{print $1}' | sort -u | grep -vxE 'disk-watcher|watcher-(detect|report|macos|windows)|libc|windows-.*' || true)
if [ -n "$outside" ]; then
    echo "not on the list of allowed dependencies: $outside" >&2
    exit 1
fi
# On a Mac, the code for Windows is checked too. It needs: rustup target add x86_64-pc-windows-msvc
if rustup target list --installed 2>/dev/null | grep -q x86_64-pc-windows-msvc; then
    cargo clippy --quiet --workspace --exclude probes --all-targets --target x86_64-pc-windows-msvc -- -D warnings
fi
echo "all checks passed"
