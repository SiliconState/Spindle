#!/usr/bin/env bash
# The package's JS glue for a built wasm, into OUT_DIR (spindle_embed.js and
# spindle_embed_bg.wasm): wasm-bindgen's `--target web` module, which browsers, Node and
# Electron all run (clients/js/runtime.mjs makes a runtime of it), with `__spindleDrop`
# appended (embed/glue-drop.js), so a runtime can let go of its instance. One glue for
# every host: the extension, the kit and the tests are made of this one. Run from the
# spindle directory.
#
# usage: embed/glue.sh WASM_BINDGEN_CLI WASM OUT_DIR
set -euo pipefail

bindgen=${1:?usage: embed/glue.sh WASM_BINDGEN_CLI WASM OUT_DIR}
wasm=${2:?usage: embed/glue.sh WASM_BINDGEN_CLI WASM OUT_DIR}
out=${3:?usage: embed/glue.sh WASM_BINDGEN_CLI WASM OUT_DIR}
want=$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' embed/Cargo.toml)
have=$("$bindgen" --version | awk '{print $2}')
if [ "$have" != "$want" ]; then
    echo "wasm-bindgen CLI $have does not match the crate's $want" >&2
    exit 1
fi
"$bindgen" --target web --out-dir "$out" "$wasm"
# A module is never unloaded, so the drop lets go of what the glue holds of its instance:
# the instance itself and the views of its memory. A glue that keeps them some other way
# (another wasm-bindgen) would keep a dropped instance's memory.
for held in '^let wasmModule, wasmInstance, wasm;$' '^let cachedDataViewMemory0 = null;$' \
    '^let cachedUint8ArrayMemory0 = null;$'; do
    grep -q "$held" "$out/spindle_embed.js" || {
        echo "the wasm-bindgen glue keeps its instance some other way: check embed/glue-drop.js" >&2
        exit 1
    }
done
# And only those two views: one more would be kept by a dropped instance's glue.
views=$(grep -c '^let cached.*Memory0' "$out/spindle_embed.js" || true)
[ "$views" = 2 ] || {
    echo "the wasm-bindgen glue keeps $views views of its memory, not 2: check embed/glue-drop.js" >&2
    exit 1
}
cat embed/glue-drop.js >> "$out/spindle_embed.js"
