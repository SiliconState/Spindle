#!/usr/bin/env bash
# Builds a try-it kit of the embedded package in one folder: the release wasm with
# its glue (one, for Node and browsers: embed/glue.sh), the JavaScript clients, the
# example, the guide (TRYING.md) and a package.json, so the folder is also a package
# (`npm pack`; embed/tests/pack.sh installs and runs one). Run from the spindle directory.
#
# usage: embed/kit.sh [WASM_BINDGEN_CLI] [OUT_DIR]   (OUT_DIR defaults to embed/kit)
set -euo pipefail

bindgen=${1:-wasm-bindgen}
out=${2:-embed/kit}
# The wasm names source files in its panic messages: under /src (this checkout's parent,
# holding spindle/ and dext-engine/) and /cargo, not this machine's directories.
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$(cd .. && pwd)=/src --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" \
    cargo build --locked --release -p spindle-embed --target wasm32-unknown-unknown
wasm=target/wasm32-unknown-unknown/release/spindle_embed.wasm
rm -rf "$out"
mkdir -p "$out/clients" "$out/examples"
embed/glue.sh "$bindgen" "$wasm" "$out/web"
cp clients/js/common.mjs clients/js/embedded.mjs clients/js/embedded.d.mts clients/js/embedded-node.mjs \
    clients/js/embedded-node.d.mts clients/js/opfs.mjs clients/js/runtime.mjs clients/js/runtime.d.mts \
    clients/js/spindle.mjs "$out/clients/"
cp embed/examples/try_node.mjs embed/examples/relay.mjs "$out/examples/"
cp -r embed/examples/browser "$out/examples/"
cp embed/TRYING.md "$out/"
# Spindle's license goes with it, where this checkout has it (the repository's root).
if [ -f ../LICENSE ]; then cp ../LICENSE "$out/"; fi
# The kit is a package too: `npm pack` of it gives a tarball an app installs (nothing in
# it needs a Rust toolchain), which a release carries. Private, so no registry takes it
# by mistake. Its version is the release's (the extension's manifest names it).
version=$(sed -n 's/^ *"version": "\(.*\)",$/\1/p' chrome/manifest.json)
[ -n "$version" ] || { echo "chrome/manifest.json names no version" >&2; exit 1; }
cat > "$out/package.json" <<PACKAGE
{
  "name": "spindle-embed",
  "version": "$version",
  "private": true,
  "description": "Spindle inside a JS/TS app: durable agent sessions in Node, Electron or a browser worker",
  "license": "MIT",
  "repository": "github:SiliconState/Spindle",
  "homepage": "https://github.com/SiliconState/Spindle/blob/main/docs/embedded.md",
  "type": "module",
  "engines": { "node": ">=20" },
  "exports": {
    ".": { "types": "./clients/embedded-node.d.mts", "default": "./clients/embedded-node.mjs" },
    "./clients/*": "./clients/*",
    "./web/*": "./web/*"
  }
}
PACKAGE
echo "kit in $out ($(du -h "$out/web/spindle_embed_bg.wasm" | cut -f1) wasm)"
