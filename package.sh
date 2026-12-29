#!/bin/sh
# Builds the package for other people: one program for Apple silicon and Intel, with the README.
#
#   SIGN_AS="Developer ID Application: ..." NOTARY_PROFILE=name ./package.sh
#
# The certificate and the profile stay in the keychain of the person who publishes. Without them the
# package is only good for trying it on this Mac. TARGETS can name fewer processors.
set -eu
cd "$(dirname "$0")"
targets=${TARGETS:-"aarch64-apple-darwin x86_64-apple-darwin"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out=target/package/disk-watcher-$version
export MACOSX_DEPLOYMENT_TARGET=11.0

rm -rf target/package
mkdir -p "$out"
programs=
for t in $targets; do
    cargo build -q --release -p disk-watcher --target "$t"
    programs="$programs target/$t/release/disk-watcher"
done
# shellcheck disable=SC2086
lipo -create $programs -output "$out/disk-watcher"
cp README.md "$out/"
if [ -f LICENSE ]; then cp LICENSE "$out/"; else echo "There is no LICENSE yet."; fi

codesign --force --options runtime ${SIGN_AS:+--timestamp} --sign "${SIGN_AS:--}" "$out/disk-watcher"
codesign --verify --strict "$out/disk-watcher"
ditto -c -k --keepParent "$out" "$out.zip"
if [ -n "${NOTARY_PROFILE:-}" ]; then
    xcrun notarytool submit "$out.zip" --keychain-profile "$NOTARY_PROFILE" --wait
fi
lipo -info "$out/disk-watcher"
ls -l "$out.zip"
