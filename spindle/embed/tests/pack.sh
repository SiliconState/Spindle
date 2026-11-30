#!/usr/bin/env bash
# The package installed as an app installs it: builds the kit (embed/kit.sh), packs it
# (`npm pack`), installs the tarball into a new, empty project and runs
# embed/tests/packed.mjs there with no Rust toolchain on PATH (node and the system's own
# tools only). SPINDLE_BIN, a native spindle, continues the session's bundle; with
# SPINDLE_BROWSER (a Chrome) and SPINDLE_DIST (a built Spindle for Browser, chrome/build.sh)
# the extension then imports the last bundle and continues it too
# (chrome/tests/bundle_in.mjs). Nothing is published: the package is private, and the
# tarball goes with the temporary directory unless SPINDLE_PACKED names a directory to
# leave it in once every check has passed (a release attaches that one). Run from the
# spindle directory.
#
# usage: [SPINDLE_BIN=...] [SPINDLE_BROWSER=... SPINDLE_DIST=...] [SPINDLE_PACKED=DIR] embed/tests/pack.sh [WASM_BINDGEN_CLI]
set -euo pipefail

bindgen=${1:-wasm-bindgen}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
embed/kit.sh "$bindgen" "$work/kit"
tarball=$(cd "$work" && npm pack --silent ./kit)
echo "packed $tarball ($(du -h "$work/$tarball" | cut -f1))"

# A project of its own, holding the tarball's package and the test alone.
mkdir "$work/app"
printf '{ "name": "packed-app", "private": true, "type": "module" }\n' > "$work/app/package.json"
(cd "$work/app" && npm install --silent --offline --no-audit --no-fund "../$tarball")
cp embed/tests/packed.mjs embed/tests/scripted.mjs "$work/app/"
# No Rust toolchain: node's own directory and the system's, nothing of the user's.
node_dir=$(dirname "$(command -v node)")
binary=${SPINDLE_BIN:+$(cd "$(dirname "$SPINDLE_BIN")" && pwd)/$(basename "$SPINDLE_BIN")}
(cd "$work/app" && env -i HOME="$work/home" TMPDIR="${TMPDIR:-/tmp}" PATH="$node_dir:/usr/bin:/bin" \
    ${binary:+SPINDLE_BIN="$binary"} node packed.mjs "$work/last.spindle")

if [ -n "${SPINDLE_BROWSER:-}" ] && [ -n "${SPINDLE_DIST:-}" ]; then
    node chrome/tests/bundle_in.mjs "$SPINDLE_DIST" "$work/last.spindle" ${binary:+native}
else
    echo "the bundle was not continued in Spindle for Browser: set SPINDLE_BROWSER and SPINDLE_DIST"
fi
if [ -n "${SPINDLE_PACKED:-}" ]; then
    mkdir -p "$SPINDLE_PACKED"
    cp "$work/$tarball" "$SPINDLE_PACKED/"
    echo "the tarball is in $SPINDLE_PACKED/$tarball"
fi
